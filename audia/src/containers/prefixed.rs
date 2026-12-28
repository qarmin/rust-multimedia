//! A file with a new start in front of what is left of the old one.

use alloc::vec::Vec;

use crate::{error::Result, input::Input, source::Source};

pub(crate) struct Prefixed<'a> {
    start: Vec<u8>,
    rest: Input<'a>,
    /// Where the rest begins in the old file.
    from: u64,
    joined: Vec<u8>,
}

impl<'a> Prefixed<'a> {
    pub(crate) const fn new(start: Vec<u8>, rest: Input<'a>, from: u64) -> Self {
        Self {
            start,
            rest,
            from,
            joined: Vec::new(),
        }
    }

    /// Turns places in the new file into those of the old one.
    pub(crate) fn old_place(&self) -> impl Fn(u64) -> u64 + use<> {
        let (added, from) = (self.start.len() as u64, self.from);
        move |place| place.saturating_sub(added) + from
    }
}

impl Source for Prefixed<'_> {
    fn size(&self) -> u64 {
        (self.rest.size() - self.from).saturating_add(self.start.len() as u64)
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let added = self.start.len() as u64;
        if offset >= added {
            return self.rest.up_to((offset - added).saturating_add(self.from), len);
        }
        let own = self.start.get(offset as usize..).unwrap_or_default();
        if len <= own.len() {
            return Ok(own.get(..len).unwrap_or_default());
        }
        self.joined.clear();
        self.joined.extend_from_slice(own);
        self.joined
            .extend_from_slice(self.rest.up_to(self.from, len - own.len())?);
        Ok(&self.joined)
    }
}
