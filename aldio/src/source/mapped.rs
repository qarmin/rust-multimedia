use std::{fs::File, path::Path};

use memmap2::Mmap;

use super::{Source, slice_at};
use crate::error::{Error, Result};

/// A file mapped into memory: packets are lent without copying.
#[derive(Debug)]
pub struct MappedFile {
    /// `None` for an empty file, which some systems refuse to map.
    map: Option<Mmap>,
}

impl MappedFile {
    /// The file must not be truncated by another process while it is mapped: reading past the new end stops the process with a signal. [`crate::FileSource`] has no such trap.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let read_error = |source| Error::reading(path, source);
        let file = File::open(path).map_err(read_error)?;
        if file.metadata().map_err(read_error)?.len() == 0 {
            return Ok(Self { map: None });
        }
        #[expect(unsafe_code, reason = "mapping a file has no safe interface")]
        // SAFETY: the map is read only and lives as long as every slice borrowed from it. A change of the file by another process can change the bytes, which are only parsed as untrusted data with bounds checks.
        let map = unsafe { Mmap::map(&file) }.map_err(read_error)?;
        Ok(Self { map: Some(map) })
    }

    pub fn bytes(&self) -> &[u8] {
        self.map.as_deref().unwrap_or_default()
    }
}

impl Source for MappedFile {
    fn size(&self) -> u64 {
        self.bytes().len() as u64
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        Ok(slice_at(self.bytes(), offset, len))
    }
}
