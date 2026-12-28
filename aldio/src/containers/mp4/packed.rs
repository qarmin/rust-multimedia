//! Old films of QuickTime whose description is compressed.

use alloc::{boxed::Box, vec::Vec};

use super::boxes::{self, Kind};
use crate::{
    error::{Error, Result},
    inflate,
    input::Input,
    source::Source,
};

const MOVIE: Kind = *b"moov";
/// Stands in the place of the packed description, so that only the other one is found.
const FREE: Kind = *b"free";
const PACKED: Kind = *b"cmov";
const HEADER_BYTES: u64 = 8;
/// Descriptions stand in front of the sound or behind it, with few other boxes around.
const MOST_BOXES: usize = 16;

/// The file with its description as it was before it was packed, behind everything else, so that all places in the file stay what they are. Other files stay as they are.
pub(crate) fn in_plain_form(mut input: Input<'_>, start: u64) -> Result<Input<'_>> {
    const LARGEST: usize = 1 << 26;
    const WHAT: &str = "a compressed description of the sound";
    let Some((name, packed)) = find(&mut input, start)? else {
        return Ok(input);
    };
    if input.is_endless() {
        return Err(Error::unsupported(
            "a compressed description of the sound (cmov) in a stream",
        ));
    }
    let parts = boxes::all(&mut input, packed)?;
    let part = |kind: Kind| parts.iter().find(|part| part.kind == kind);
    let missing = || Error::damaged("a compressed description of the sound is not complete", name);
    let method: Kind = part(*b"dcom").ok_or_else(missing)?.read(&mut input, WHAT)?.array()?;
    if method != *b"zlib" {
        return Err(Error::unsupported(
            "a description of the sound that is not compressed with zlib",
        ));
    }
    let cancel = input.control().cancel.clone();
    let mut data = part(*b"cmvd").ok_or_else(missing)?.read(&mut input, WHAT)?;
    let bytes = data.u32()? as usize;
    let place = data.offset();
    let data = data.bytes(data.left())?;
    let movie = inflate::unpack(data, bytes.min(LARGEST), &cancel).map_err(|error| error.at_offset(place))?;
    let control = input.control().clone();
    let mut patches = Vec::from([(name, FREE.to_vec())]);
    patches.extend(right_size_of_last(&mut input, start)?);
    let source = Unpacked {
        size: input.size(),
        input,
        patches,
        movie,
        joined: Vec::new(),
    };
    Ok(Input::new(Box::new(source), control))
}

/// Where the name of the box with a packed description stands, and the packed one inside of it.
fn find(input: &mut Input<'_>, start: u64) -> Result<Option<(u64, core::ops::Range<u64>)>> {
    let end = input.size();
    let mut position = start;
    for _ in 0..MOST_BOXES {
        let next = match boxes::first(input, position..end) {
            Ok(Some(next)) => next,
            Ok(None) => break,
            // Those who read all boxes judge it.
            Err(error) if error.is_damage() => break,
            Err(error) => return Err(error),
        };
        if next.kind == MOVIE {
            let inner = match boxes::first(input, next.body.clone()) {
                Err(error) if error.is_damage() => None,
                inner => inner?,
            };
            let inner = inner.filter(|inner| inner.kind == PACKED);
            // The size stands in front of the name.
            return Ok(inner.map(|inner| (next.start + size_of::<u32>() as u64, inner.body)));
        }
        if next.missing > 0 || input.is_endless() && next.kind == *b"mdat" {
            break;
        }
        position = next.body.end;
    }
    Ok(None)
}

/// The box that takes everything up to the end of the file, as one that was cut off does, would take the new description as well.
fn right_size_of_last(input: &mut Input<'_>, start: u64) -> Result<Option<(u64, Vec<u8>)>> {
    let end = input.size();
    let last = boxes::all(input, start..end)?.into_iter().last();
    let Some(last) = last.filter(|last| last.body.end == end) else {
        return Ok(None);
    };
    let size = end - last.start;
    Ok(u32::try_from(size)
        .ok()
        .filter(|_| last.body.start - last.start <= HEADER_BYTES)
        .map(|size| (last.start, size.to_be_bytes().to_vec()))
        .or_else(|| {
            let is_long = last.body.start - last.start > HEADER_BYTES;
            is_long.then(|| (last.start + HEADER_BYTES, size.to_be_bytes().to_vec()))
        }))
}

struct Unpacked<'a> {
    input: Input<'a>,
    size: u64,
    /// Bytes that stand in the place of others.
    patches: Vec<(u64, Vec<u8>)>,
    /// A whole box.
    movie: Vec<u8>,
    joined: Vec<u8>,
}

impl Source for Unpacked<'_> {
    fn size(&self) -> u64 {
        self.size + self.movie.len() as u64
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let end = offset.saturating_add(len as u64);
        let is_patched = |&(place, ref patch): &(u64, Vec<u8>)| offset < place + patch.len() as u64 && end > place;
        if end <= self.size && !self.patches.iter().any(is_patched) {
            return self.input.up_to(offset, len);
        }
        self.joined.clear();
        if offset < self.size {
            let own = (self.size - offset).min(len as u64) as usize;
            self.joined.extend_from_slice(self.input.up_to(offset, own)?);
        }
        let patched = |(place, patch): &(u64, Vec<u8>)| (*place..).zip(patch.clone()).collect::<Vec<_>>();
        for (place, new) in self.patches.iter().flat_map(patched) {
            let index = place.checked_sub(offset).and_then(|index| usize::try_from(index).ok());
            if let Some(byte) = index.and_then(|index| self.joined.get_mut(index)) {
                *byte = new;
            }
        }
        let behind = offset.saturating_sub(self.size);
        let behind = usize::try_from(behind).unwrap_or(usize::MAX);
        let movie = self.movie.get(behind..).unwrap_or_default();
        let left = len - self.joined.len();
        self.joined.extend_from_slice(movie.get(..left).unwrap_or(movie));
        Ok(&self.joined)
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::control::Control;

    #[test]
    fn the_description_stands_behind_the_file() {
        let source = Unpacked {
            input: Input::new(Box::new(vec![1; 20]), Control::default()),
            size: 20,
            patches: vec![(4, FREE.to_vec()), (18, vec![3])],
            movie: vec![2; 6],
            joined: Vec::new(),
        };
        let mut expected = vec![1; 20];
        expected[4..8].copy_from_slice(&FREE);
        expected[18] = 3;
        expected.extend([2; 6]);
        let mut input = Input::new(Box::new(source), Control::default());
        for start in 0..=26 {
            for end in start..=28 {
                let there = &expected[start..end.min(26)];
                assert_eq!(input.up_to(start as u64, end - start).unwrap(), there);
            }
        }
    }
}
