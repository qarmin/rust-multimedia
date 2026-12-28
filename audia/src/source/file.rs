use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use super::{SeekSource, Source, patient::PatientFile};
use crate::{
    control::Cancel,
    error::{Error, Result},
};

/// A file read through a small window of its bytes. Operations that can be stopped let a thread of its own read it, so that nobody waits for a slow disk after a stop.
#[derive(Debug)]
pub struct FileSource {
    file: SeekSource<PatientFile>,
    path: PathBuf,
}

impl FileSource {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let file = File::open(path).map_err(|error| Error::reading(path, error))?;
        Self::from_open(file, path)
    }

    /// Of a file that is open already. The path only appears in the messages of errors.
    pub fn from_open(file: File, path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        let size = file.metadata().and_then(|metadata| {
            if metadata.is_dir() {
                return Err(io::ErrorKind::IsADirectory.into());
            }
            Ok(metadata.len())
        });
        let size = size.map_err(|error| Error::reading(&path, error))?;
        let file = SeekSource::with_size(PatientFile::new(Arc::new(Mutex::new(file)), size), size);
        Ok(Self { file, path })
    }
}

impl Source for FileSource {
    fn size(&self) -> u64 {
        self.file.len()
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        // Asked first, because the read lends the file.
        if let Err(error) = self.file.load(offset, len) {
            return Err(if self.file.inner().is_cancelled() {
                Error::cancelled()
            } else {
                Error::reading(&self.path, error).at_offset(offset)
            });
        }
        Ok(self.file.loaded(offset, len))
    }

    fn set_cancel(&mut self, cancel: &Cancel) {
        self.file.inner_mut().set_cancel(cancel);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_same_as_memory() {
        let content: Vec<u8> = (0..200_000_u32).map(|index| (index * 7 / 3) as u8).collect();
        let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tmp/test_out");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("file_source_{}", std::process::id()));
        std::fs::write(&path, &content).unwrap();
        let mut file = FileSource::open(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        let mut memory = content.as_slice();
        assert_eq!(file.size(), memory.size());
        let in_a_row = (0..20_u64).map(|index| (index * 9999, 10_000));
        let places = [
            (0, 10),
            (5, 70_000),
            (65_530, 20),
            (199_990, 100),
            (100, 1),
            (200_000, 5),
            (u64::MAX, 1),
            (0, usize::MAX),
        ];
        let places: Vec<_> = places
            .into_iter()
            .chain(in_a_row)
            .chain([(131_072, 9), (3, 3)])
            .collect();
        let cancel = Cancel::default();
        for has_thread in [false, true] {
            if has_thread {
                file.set_cancel(&cancel);
            }
            for &(offset, len) in &places {
                assert_eq!(
                    file.read_at(offset, len).unwrap(),
                    memory.read_at(offset, len).unwrap(),
                    "{offset} {len}"
                );
            }
        }
    }

    #[test]
    fn a_missing_file_names_its_path() {
        let error = FileSource::open("no/such/file.wav").unwrap_err();
        assert!(error.to_string().contains("no/such/file.wav"));
        assert!(std::error::Error::source(&error).is_some());
    }
}
