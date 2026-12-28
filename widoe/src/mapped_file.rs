use std::{fs::File, ops::Deref, path::Path, sync::Arc};

use memmap2::Mmap;

use crate::error::{Error, Result};

/// A file mapped into memory; dereferences to its bytes, which is what the demuxers work on.
#[derive(Debug)]
pub struct MappedFile {
    /// `None` for an empty file, which some systems refuse to map.
    map: Option<Mmap>,
}

impl MappedFile {
    /// The file must not be truncated by another process while it is mapped: reading past the new end stops the
    /// process with a signal.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let read_error = |source| Error::Read {
            path: path.to_path_buf(),
            source: Arc::new(source),
        };
        let file = File::open(path).map_err(read_error)?;
        if file.metadata().map_err(read_error)?.len() == 0 {
            return Ok(Self { map: None });
        }
        // SAFETY: the map is read only and lives as long as every slice borrowed from it. A change of the file by another process can change the bytes, which are only parsed as untrusted data with bounds checks.
        let map = unsafe { Mmap::map(&file) }.map_err(read_error)?;
        Ok(Self { map: Some(map) })
    }
}

impl Deref for MappedFile {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        self.map.as_deref().unwrap_or_default()
    }
}
