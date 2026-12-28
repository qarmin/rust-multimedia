//! Tables whose chunks have several descriptions, and those that count the samples inside of blocks.

use alloc::vec::Vec;

use super::{Cursor, Run, SampleTable, Sizes};
use crate::error::{Error, Result};

/// What a table counts in sound with one description.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Units {
    /// Samples of PCM with this size.
    Samples {
        bytes: u32,
    },
    /// The samples inside of blocks, or the blocks.
    Blocks {
        bytes: u32,
        samples: u32,
    },
    Packets,
}

impl SampleTable {
    /// For every entry of `stsd` its place in the list of different descriptions, `None` when it cannot be read.
    pub(in super::super) fn set_descriptions(&mut self, places: Vec<Option<u16>>) {
        self.descriptions = places;
    }

    /// The place of the entry with this number, which counts from 1. Numbers without an entry are taken for the first.
    pub(in super::super) fn description_of(&self, number: u32) -> Result<u16> {
        let place = (number as usize).checked_sub(1);
        let place = place.and_then(|index| self.descriptions.get(index)).copied();
        place
            .unwrap_or(Some(0))
            .ok_or_else(|| Error::unsupported("a second description of the sound that cannot be read"))
    }

    /// Makes the description that is used first the first one, and returns its old place.
    pub(in super::super) fn begin_with_used(&mut self) -> u16 {
        let used = self.chunks.first().map_or(0, |chunk| chunk.description);
        let swap = |place: &mut u16| {
            if *place == used {
                *place = 0;
            } else if *place == 0 {
                *place = used;
            }
        };
        if used != 0 {
            self.descriptions.iter_mut().flatten().for_each(swap);
            self.chunks
                .iter_mut()
                .map(|chunk| &mut chunk.description)
                .for_each(swap);
        }
        used
    }

    pub(in super::super) fn description_at(&self, cursor: &Cursor) -> u16 {
        self.chunks.get(cursor.chunk).map_or(0, |chunk| chunk.description)
    }

    pub(in super::super) fn has_several_descriptions(&self) -> bool {
        self.chunks.iter().any(|chunk| chunk.description != 0)
    }

    /// Whether all sound has the description that stands first in the file.
    #[cfg(any(feature = "repair", feature = "cut"))]
    pub(crate) fn uses_only_first(&self) -> bool {
        self.descriptions.first().is_none_or(|&place| place == Some(0)) && !self.has_several_descriptions()
    }

    /// Makes one sample of every block of a codec, when the table counts the samples inside of the blocks.
    pub(in super::super) fn group(&mut self, block_bytes: u32, block_samples: u32) {
        let Sizes::Fixed(size) = self.sizes else {
            return;
        };
        if !is_inside(size, block_bytes) || block_samples == 0 {
            return;
        }
        self.group_chunks(&[(block_bytes, block_samples)]);
        self.sizes = Sizes::Fixed(block_bytes);
        // The first duration counts for all: blocks have the same length.
        self.runs.truncate(1);
        if let Some(run) = self.runs.first_mut() {
            run.duration = run.duration.saturating_mul(block_samples);
        }
    }

    /// Like [`Self::group`] for sound with several descriptions, of which `units` tells what each counts.
    pub(in super::super) fn group_each(&mut self, units: &[Units]) -> Result<()> {
        let Sizes::Fixed(size) = self.sizes else {
            return if units.iter().any(|units| matches!(units, Units::Samples { .. })) {
                Err(mixed())
            } else {
                Ok(())
            };
        };
        let counts_inside = |units: &Units| match *units {
            Units::Samples { .. } => true,
            Units::Blocks { bytes, .. } => is_inside(size, bytes),
            Units::Packets => false,
        };
        if !units.iter().any(counts_inside) {
            return Ok(());
        }
        let blocks = units.iter().map(|&units| match units {
            Units::Samples { bytes } => Ok((bytes, 1)),
            Units::Blocks { bytes, samples } if samples > 0 => Ok((bytes, samples)),
            _ => Err(mixed()),
        });
        let blocks: Vec<_> = blocks.collect::<Result<_>>()?;
        let duration = self.runs.first().map_or(0, |run| run.duration);
        let starts: Vec<_> = self
            .chunks
            .iter()
            .map(|chunk| (chunk.first, chunk.description))
            .collect();
        self.group_chunks(&blocks);
        self.runs.clear();
        let mut before = None;
        for (&(sample, description), chunk) in starts.iter().zip(&self.chunks) {
            if before.replace(description) == Some(description) {
                continue;
            }
            let (_, samples) = blocks.get(usize::from(description)).copied().unwrap_or((0, 1));
            self.runs.push(Run {
                first: chunk.first,
                time: i64::try_from(sample.saturating_mul(duration.into())).unwrap_or(i64::MAX),
                duration: duration.saturating_mul(samples),
            });
        }
        self.sizes = Sizes::PerDescription(blocks.into_iter().map(|(bytes, _)| bytes).collect());
        Ok(())
    }

    /// Lets the chunks count blocks, whose bytes and samples `blocks` tells for every description.
    fn group_chunks(&mut self, blocks: &[(u32, u32)]) {
        #[cfg(feature = "repair")]
        if let (Sizes::Fixed(size), Some(&(_, samples))) = (&self.sizes, blocks.first()) {
            self.inner = Some((*size, samples));
        }
        let ends: Vec<_> = self.spans().map(|(_, end)| end).collect();
        let mut count = 0;
        for (chunk, end) in self.chunks.iter_mut().zip(ends) {
            let samples = end.saturating_sub(chunk.first);
            let (_, in_block) = blocks.get(usize::from(chunk.description)).copied().unwrap_or((0, 1));
            chunk.first = count;
            count += samples.div_ceil(u64::from(in_block));
        }
        self.samples = count;
    }
}

/// Whether samples of this size are parts of a block. MACE has blocks of one byte, which is also the size that tables tell for its samples.
const fn is_inside(size: u32, block_bytes: u32) -> bool {
    size < block_bytes || size == 1 && block_bytes == 1
}

fn mixed() -> Error {
    Error::unsupported("a track that changes between single samples and packets")
}
