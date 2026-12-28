//! Bytes that a repair puts in the place of others.

use std::{collections::BTreeMap, ops::Range};

#[cfg(any(feature = "avi", feature = "mpegps", feature = "wav"))]
use crate::source::Source;
#[cfg(feature = "matroska")]
use crate::{containers, error::Error};
use crate::{error::Result, input::Input, output::Output};

/// Bytes that replace others, by their place.
#[derive(Default)]
pub(super) struct Patches(pub(super) BTreeMap<u64, Vec<u8>>);

impl Patches {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn is_free(&self, place: &Range<u64>) -> bool {
        self.0
            .range(..place.end)
            .next_back()
            .is_none_or(|(offset, data)| offset + data.len() as u64 <= place.start)
    }

    /// Adds the checksums of clusters that do not fit what will be there. Returns whether there are any, `None` when the structure of the file is damaged.
    #[cfg(feature = "matroska")]
    pub(super) fn correct_checksums(&mut self, input: &mut Input<'_>, start: u64) -> Result<Option<bool>> {
        const PIECE_BYTES: u64 = 1 << 16;
        let clusters = containers::matroska::checksums::Clusters::find(input, start)?;
        if !clusters.are_all {
            return Ok(None);
        }
        let mut has_changes = false;
        for (place, covers) in clusters.checksums {
            let mut hasher = crc32fast::Hasher::new();
            let mut hash = |input: &mut Input<'_>, part: Range<u64>| {
                let mut position = part.start;
                while position < part.end {
                    let len = (part.end - position).min(PIECE_BYTES);
                    hasher.update(input.exactly(position, len as usize, "a cluster")?);
                    position += len;
                }
                Ok::<_, Error>(())
            };
            let mut position = covers.start;
            for (&offset, data) in self.0.range(covers.clone()) {
                hash(input, position..offset)?;
                let mut patch = Input::new(Box::new(data.as_slice()), input.control().clone());
                hash(&mut patch, 0..data.len() as u64)?;
                position = offset + data.len() as u64;
            }
            hash(input, position..covers.end)?;
            let right = hasher.finalize().to_le_bytes();
            if input.exactly(place, right.len(), "a checksum")? != right {
                has_changes = true;
                self.0.insert(place, right.to_vec());
            }
        }
        Ok(Some(has_changes))
    }

    /// Gives patches of whole words, which are in the usual order of bytes, the order of the file.
    #[cfg(feature = "wav")]
    pub(super) fn swap(&mut self, input: &mut Input<'_>, sound: &Range<u64>) -> Result<()> {
        const WORD_BYTES: u64 = 2;
        for (place, mut data) in core::mem::take(&mut self.0) {
            // The last word of a frame may be filled up.
            if !(data.len() as u64).is_multiple_of(WORD_BYTES) {
                let behind = place + data.len() as u64;
                data.extend_from_slice(input.exactly(behind - 1, 1, "the sound")?);
            }
            if (place - sound.start).is_multiple_of(WORD_BYTES) {
                data.as_chunks_mut::<{ WORD_BYTES as usize }>()
                    .0
                    .iter_mut()
                    .for_each(|word| word.reverse());
                self.0.insert(place, data);
            }
        }
        Ok(())
    }

    /// Copies a part of a source with the patches in it.
    pub(super) fn copy(self, input: &mut Input<'_>, part: Range<u64>, out: &mut Output<'_>) -> Result<()> {
        let mut end = part.start;
        for (offset, data) in self.0 {
            out.copy(input, end..offset)?;
            out.write(&data)?;
            end = offset + data.len() as u64;
        }
        out.copy(input, end..part.end)
    }

    /// Writes the patches over a copy in which everything lies `moved` bytes further.
    #[cfg(any(
        feature = "adx",
        feature = "au",
        feature = "dsd",
        feature = "gsm",
        feature = "wav",
        feature = "aiff"
    ))]
    pub(super) fn overwrite(self, moved: i64, out: &mut Output<'_>) -> Result<()> {
        for (offset, data) in self.0 {
            out.overwrite(offset.saturating_add_signed(moved), &data)?;
        }
        Ok(())
    }
}

/// A file as it is with the patches in it.
#[cfg(any(feature = "avi", feature = "mpegps", feature = "wav"))]
pub(super) struct Patched<'a> {
    pub(super) input: Input<'a>,
    pub(super) patches: Patches,
    pub(super) buffer: Vec<u8>,
}

#[cfg(feature = "wav")]
impl<'a> Patched<'a> {
    pub(super) fn input(input: Input<'a>, patches: impl IntoIterator<Item = (u64, Vec<u8>)>) -> Input<'a> {
        let patches = Patches(patches.into_iter().collect());
        if patches.is_empty() {
            return input;
        }
        let control = input.control().clone();
        let source = Self {
            input,
            patches,
            buffer: Vec::new(),
        };
        Input::new(Box::new(source), control)
    }
}

#[cfg(any(feature = "avi", feature = "mpegps", feature = "wav"))]
impl Source for Patched<'_> {
    fn size(&self) -> u64 {
        self.input.size()
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let wanted = offset..offset.saturating_add(len as u64);
        if self.patches.is_free(&wanted) {
            return self.input.up_to(offset, len);
        }
        self.buffer.clear();
        self.buffer.extend_from_slice(self.input.up_to(offset, len)?);
        let before = self.patches.0.range(..wanted.end).rev();
        for (&place, data) in before.take_while(|(place, data)| **place + data.len() as u64 > offset) {
            let skipped = offset.saturating_sub(place) as usize;
            let target = place.saturating_sub(offset) as usize;
            let new = data.get(skipped..).unwrap_or_default();
            let old = self.buffer.get_mut(target..).unwrap_or_default();
            old.iter_mut().zip(new).for_each(|(old, new)| *old = *new);
        }
        Ok(&self.buffer)
    }
}
