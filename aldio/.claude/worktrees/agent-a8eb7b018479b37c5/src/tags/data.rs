//! Contents of tags that share the memory they were read into. Pictures of a hundred megabytes would otherwise be copied several times, and no copy of that size may keep an operation from being stopped.

use std::{ops::Range, sync::Arc};

use crate::{control::Cancel, error::Result, output::Output};

/// Items of a tag that are read, which no real file comes close to.
pub(super) const MAX_ITEMS: usize = 1 << 16;
/// Longest text that is read. A longer one stays in the file as it is.
pub(super) const MAX_TEXT: usize = 1 << 22;
/// Shorter parts are copied instead of shared.
const SMALL_BYTES: usize = 1 << 12;
const ZEROS: &[u8] = &[0; 1 << 12];

/// A part of something that was read.
#[derive(Debug, Clone, Default)]
pub(super) struct Shared {
    whole: Arc<Vec<u8>>,
    place: Range<usize>,
}

impl From<Vec<u8>> for Shared {
    fn from(data: Vec<u8>) -> Self {
        Self {
            place: 0..data.len(),
            whole: Arc::new(data),
        }
    }
}

impl Shared {
    pub(super) fn bytes(&self) -> &[u8] {
        self.whole.get(self.place.clone()).unwrap_or_default()
    }

    /// The same for a slice that was taken from [`Self::bytes`].
    pub(super) fn part(&self, slice: &[u8]) -> Self {
        let start = slice.as_ptr().addr().checked_sub(self.whole.as_ptr().addr());
        let place = start.map_or(0..0, |start| start..start + slice.len());
        debug_assert!(
            slice.is_empty() || place.end <= self.place.end,
            "a slice of something else"
        );
        Self {
            whole: Arc::clone(&self.whole),
            place,
        }
    }
}

#[derive(Debug, Clone)]
enum Part {
    Own(Vec<u8>),
    Shared(Shared),
    Zeros(usize),
}

impl Part {
    fn len(&self) -> usize {
        match self {
            Self::Own(data) => data.len(),
            Self::Shared(data) => data.place.len(),
            &Self::Zeros(len) => len,
        }
    }
}

/// Bytes that are put together from parts.
#[derive(Debug, Clone, Default)]
pub(super) struct Parts {
    list: Vec<Part>,
    len: usize,
}

impl From<Vec<u8>> for Parts {
    fn from(data: Vec<u8>) -> Self {
        Self::from(Shared::from(data))
    }
}

impl From<Shared> for Parts {
    fn from(data: Shared) -> Self {
        Self {
            len: data.place.len(),
            list: vec![Part::Shared(data)],
        }
    }
}

impl Parts {
    pub(super) const fn len(&self) -> usize {
        self.len
    }

    /// For short pieces.
    pub(super) fn push(&mut self, data: &[u8]) {
        self.len += data.len();
        if let Some(Part::Own(last)) = self.list.last_mut() {
            last.extend_from_slice(data);
        } else {
            self.list.push(Part::Own(data.to_vec()));
        }
    }

    pub(super) fn push_zeros(&mut self, len: usize) {
        self.len += len;
        self.list.push(Part::Zeros(len));
    }

    pub(super) fn push_shared(&mut self, data: &Shared) {
        if data.place.len() < SMALL_BYTES {
            self.push(data.bytes());
        } else {
            self.len += data.place.len();
            self.list.push(Part::Shared(data.clone()));
        }
    }

    pub(super) fn append(&mut self, other: &Self) {
        for part in &other.list {
            match part {
                Part::Own(data) => self.push(data),
                Part::Shared(data) => self.push_shared(data),
                &Part::Zeros(len) => self.push_zeros(len),
            }
        }
    }

    /// In one piece, which is a copy unless there is only one part.
    pub(super) fn joined(&self, cancel: &Cancel) -> Result<Shared> {
        if let [Part::Shared(data)] = self.list.as_slice() {
            return Ok(data.clone());
        }
        let mut data = Vec::with_capacity(self.len);
        self.each(&mut |piece| cancel.copy(piece, &mut data))?;
        Ok(data.into())
    }

    pub(super) fn write(&self, out: &mut Output<'_>) -> Result<()> {
        self.each(&mut |piece| out.write(piece))
    }

    fn each(&self, take: &mut dyn FnMut(&[u8]) -> Result<()>) -> Result<()> {
        for part in &self.list {
            match part {
                Part::Own(data) => take(data)?,
                Part::Shared(data) => take(data.bytes())?,
                Part::Zeros(len) => {
                    let mut left = *len;
                    while left > 0 {
                        let zeros = ZEROS.get(..left).unwrap_or(ZEROS);
                        take(zeros)?;
                        left -= zeros.len();
                    }
                }
            }
        }
        debug_assert_eq!(self.len, self.list.iter().map(Part::len).sum::<usize>());
        Ok(())
    }
}

/// Like `Vec::retain`, for lists whose items take a while to look at.
pub(super) fn retain<T>(
    items: &mut Vec<T>,
    cancel: &Cancel,
    mut is_kept: impl FnMut(&T) -> Result<bool>,
) -> Result<()> {
    let mut result = Ok(());
    items.retain(|item| {
        if result.is_err() {
            return true;
        }
        match cancel.check().and_then(|()| is_kept(item)) {
            Ok(is_kept) => is_kept,
            Err(error) => {
                result = Err(error);
                true
            }
        }
    });
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_joined_in_their_order() {
        let cancel = Cancel::default();
        let whole = Shared::from((0..20_000).map(|index| index as u8).collect::<Vec<_>>());
        let long = whole.part(whole.bytes().get(100..10_000).unwrap());
        let short = long.part(long.bytes().get(..3).unwrap());
        let mut parts = Parts::default();
        parts.push(b"ab");
        parts.push_shared(&short);
        parts.push_shared(&long);
        parts.push_zeros(5000);
        let mut twice = Parts::default();
        twice.append(&parts);
        twice.append(&parts);
        let expected = [b"ab", short.bytes(), long.bytes(), &[0; 5000]].concat();
        assert_eq!(twice.len(), 2 * expected.len());
        assert_eq!(twice.joined(&cancel).unwrap().bytes(), expected.repeat(2));
    }
}
