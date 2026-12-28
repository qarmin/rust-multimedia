#[cfg(feature = "std")]
mod file;
#[cfg(feature = "mmap")]
mod mapped;
#[cfg(feature = "std")]
pub(crate) mod patient;
#[cfg(feature = "std")]
mod radio;
#[cfg(feature = "std")]
mod seek;
#[cfg(feature = "std")]
mod stream;

use alloc::{boxed::Box, vec::Vec};

#[cfg(feature = "std")]
pub use file::FileSource;
#[cfg(feature = "mmap")]
pub use mapped::MappedFile;
#[cfg(feature = "std")]
pub use radio::{RadioReader, RadioText};
#[cfg(feature = "std")]
pub use seek::SeekSource;
#[cfg(feature = "std")]
pub use stream::StreamSource;

use crate::{control::Cancel, error::Result};

/// Where the bytes come from: random access reads that lend their result.
///
/// Memory (`&[u8]`, `Vec<u8>`, [`MappedFile`]) lends its own bytes without copying, [`FileSource`] lends its cache. An own source, for example one that reads over the network, has to do the same with a buffer it owns.
pub trait Source: Send {
    /// Total number of bytes. A stream without a known end returns `u64::MAX`; it has ended where [`Source::read_at`] comes back short. Only the formats with [`crate::containers::ContainerFormat::reads_forward`] can be read then.
    fn size(&self) -> u64;

    /// Lends `len` bytes starting at `offset`, fewer only when the source ends before.
    ///
    /// Callers must have bounded `len`; an implementation must not allocate more than the source can fill.
    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]>;

    /// Tells who may stop the operation that reads from now on. The library asks before every read by itself; only a source whose single reads can take long needs this, to give up in the middle of one with an error of the kind [`crate::ErrorKind::Cancelled`].
    fn set_cancel(&mut self, cancel: &Cancel) {
        let _ = cancel;
    }
}

fn slice_at(data: &[u8], offset: u64, len: usize) -> &[u8] {
    let start = usize::try_from(offset).map_or(data.len(), |offset| offset.min(data.len()));
    let rest = data.get(start..).unwrap_or_default();
    rest.get(..len).unwrap_or(rest)
}

impl Source for &[u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        Ok(slice_at(self, offset, len))
    }
}

impl Source for Vec<u8> {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        Ok(slice_at(self, offset, len))
    }
}

impl<S: Source + ?Sized> Source for &mut S {
    fn size(&self) -> u64 {
        (**self).size()
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        (**self).read_at(offset, len)
    }

    fn set_cancel(&mut self, cancel: &Cancel) {
        (**self).set_cancel(cancel);
    }
}

impl<S: Source + ?Sized> Source for Box<S> {
    fn size(&self) -> u64 {
        (**self).size()
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        (**self).read_at(offset, len)
    }

    fn set_cancel(&mut self, cancel: &Cancel) {
        (**self).set_cancel(cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_is_short_only_at_the_end() {
        let mut source: &[u8] = &[1, 2, 3, 4];
        assert_eq!(source.read_at(1, 2).unwrap(), &[2, 3]);
        assert_eq!(source.read_at(3, usize::MAX).unwrap(), &[4]);
        assert_eq!(source.read_at(4, 1).unwrap(), &[] as &[u8]);
        assert_eq!(source.read_at(u64::MAX, 1).unwrap(), &[] as &[u8]);
    }
}
