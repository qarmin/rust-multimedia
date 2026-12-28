use std::{
    fmt,
    io::{self, Read, Seek, SeekFrom},
};

use super::Source;
use crate::error::{Error, Result};

/// Long enough that small reads in a row cost one system call for many packets, short enough that jumping between the parts of a file stays cheap.
const WINDOW_BYTES: usize = 64 * 1024;

/// Anything that can be read and sought, read through a small window of its bytes. [`super::FileSource`] is the one for files.
pub struct SeekSource<R> {
    inner: R,
    size: u64,
    window: Vec<u8>,
    window_start: u64,
}

impl<R> fmt::Debug for SeekSource<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeekSource")
            .field("size", &self.size)
            .field("window_start", &self.window_start)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> SeekSource<R> {
    pub fn new(mut inner: R) -> Result<Self> {
        let size = inner
            .seek(SeekFrom::End(0))
            .map_err(|error| Error::io("cannot find out the size", error))?;
        Ok(Self::with_size(inner, size))
    }

    pub(super) const fn with_size(inner: R, size: u64) -> Self {
        Self {
            inner,
            size,
            window: Vec::new(),
            window_start: 0,
        }
    }

    pub(super) const fn len(&self) -> u64 {
        self.size
    }

    pub(super) const fn inner(&self) -> &R {
        &self.inner
    }

    pub(super) const fn inner_mut(&mut self) -> &mut R {
        &mut self.inner
    }

    /// Brings bytes into the window.
    pub(super) fn load(&mut self, offset: u64, len: usize) -> io::Result<()> {
        let len = self.len_at(offset, len);
        if len == 0 || self.position_in_window(offset, len).is_some() {
            return Ok(());
        }
        self.fill_window(offset, len.max(WINDOW_BYTES))
            .inspect_err(|_| self.window.clear())
    }

    /// What [`Self::load`] has just brought.
    pub(super) fn loaded(&self, offset: u64, len: usize) -> &[u8] {
        let start = offset
            .checked_sub(self.window_start)
            .and_then(|start| usize::try_from(start).ok());
        let rest = start.and_then(|start| self.window.get(start..)).unwrap_or_default();
        rest.get(..self.len_at(offset, len)).unwrap_or(rest)
    }

    fn len_at(&self, offset: u64, len: usize) -> usize {
        (len as u64).min(self.size.saturating_sub(offset)) as usize
    }

    fn position_in_window(&self, offset: u64, len: usize) -> Option<usize> {
        let position = usize::try_from(offset.checked_sub(self.window_start)?).ok()?;
        (position.checked_add(len)? <= self.window.len()).then_some(position)
    }

    fn fill_window(&mut self, offset: u64, len: usize) -> io::Result<()> {
        self.window.clear();
        self.window_start = offset;
        self.inner.seek(SeekFrom::Start(offset))?;
        let wanted = (len as u64).min(self.size.saturating_sub(offset));
        self.window.try_reserve(wanted as usize)?;
        self.inner.by_ref().take(wanted).read_to_end(&mut self.window)?;
        Ok(())
    }
}

impl<R: Read + Seek + Send> Source for SeekSource<R> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        self.load(offset, len)
            .map_err(|error| Error::io("cannot read", error).at_offset(offset))?;
        Ok(self.loaded(offset, len))
    }
}
