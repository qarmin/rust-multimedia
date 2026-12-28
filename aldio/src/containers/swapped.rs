//! Files written in words of 16 bits with the other order of bytes.

use alloc::{boxed::Box, sync::Arc, vec, vec::Vec};
use core::ops::Range;

use crate::{control::LongList, error::Result, input::Input, source::Source};

/// Gives the bytes of every pair the usual order. All places stay what they are.
pub(super) struct Swapped<'a> {
    input: Input<'a>,
    /// Where parts that consist of pairs begin. Each ends where the next one begins, with a single byte when its length is odd.
    starts: Arc<LongList<u64>>,
    end: u64,
    buffer: Vec<u8>,
}

impl<'a> Swapped<'a> {
    /// `part` is what consists of pairs; tags around it do not.
    pub(super) fn input(input: Input<'a>, part: Range<u64>) -> Input<'a> {
        Self::in_parts(input, Arc::new(vec![part.start].into()), part.end)
    }

    pub(super) fn in_parts(input: Input<'a>, starts: Arc<LongList<u64>>, end: u64) -> Input<'a> {
        let control = input.control().clone();
        let source = Self {
            input,
            starts,
            end,
            buffer: Vec::new(),
        };
        Input::new(Box::new(source), control)
    }
}

fn swap(data: &mut [u8]) {
    for pair in data.as_chunks_mut::<2>().0 {
        pair.reverse();
    }
}

/// The start of a file whose words of 16 bits have the other order of bytes, in the usual one. `find_start` has to find frames that begin with `sync` in it.
#[cfg(any(feature = "ac3", feature = "dts"))]
pub(super) fn in_usual_order(data: &[u8], sync: &[u8], find_start: fn(&[u8]) -> Option<usize>) -> Option<Vec<u8>> {
    let mut swapped_sync = sync.to_vec();
    swap(&mut swapped_sync);
    memchr::memmem::find(data, &swapped_sync)?;
    let mut data = data.to_vec();
    swap(&mut data);
    find_start(&data).map(|_| data)
}

impl Source for Swapped<'_> {
    fn size(&self) -> u64 {
        self.input.size()
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        // The first byte may be the second one of a pair, and the last one the first of another.
        let ahead = usize::from(offset > 0);
        let from = offset - ahead as u64;
        let data = self.input.up_to(from, len.saturating_add(ahead + 1))?;
        self.buffer.clear();
        self.buffer.extend_from_slice(data);
        let read_end = from + self.buffer.len() as u64;
        let mut index = self.starts.partition_point(|&start| start <= from).saturating_sub(1);
        while let Some(&start) = self.starts.get(index).filter(|&&start| start < read_end) {
            index += 1;
            let end = self.starts.get(index).map_or(self.end, |&next| next).min(read_end);
            let first = if from > start { from + (from - start) % 2 } else { start };
            let pairs = first.saturating_sub(from) as usize..end.saturating_sub(from) as usize;
            if let Some(pairs) = self.buffer.get_mut(pairs) {
                swap(pairs);
            }
        }
        let read = self.buffer.get(ahead..).unwrap_or_default();
        Ok(read.get(..len).unwrap_or(read))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Control;

    #[test]
    fn pairs_are_swapped_wherever_reading_begins() {
        let data: Vec<u8> = (0..10).collect();
        let expected = [0, 2, 1, 4, 3, 6, 5, 7, 8, 9];
        let mut input = Swapped::input(Input::new(Box::new(data), Control::default()), 1..8);
        for start in 0..=expected.len() {
            for len in 0..=expected.len() {
                let end = (start + len).min(expected.len());
                assert_eq!(input.up_to(start as u64, len).unwrap(), &expected[start..end]);
            }
        }
    }

    #[test]
    fn pairs_may_begin_at_other_places_behind_a_gap() {
        let data: Vec<u8> = (0..10).collect();
        let expected = [1, 0, 2, 4, 3, 6, 5, 7, 9, 8];
        let starts = Arc::new(vec![0, 3, 8].into());
        let mut input = Swapped::in_parts(Input::new(Box::new(data), Control::default()), starts, 10);
        for start in 0..expected.len() {
            for end in start..=expected.len() {
                assert_eq!(input.up_to(start as u64, end - start).unwrap(), &expected[start..end]);
            }
        }
    }
}
