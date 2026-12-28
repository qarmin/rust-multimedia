#[cfg(feature = "convert")]
use std::io::Read as _;
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, BufWriter, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf, Prefix},
    process,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use crate::error::{Error, Result};

const BUFFER: usize = 1 << 20;

/// What to do with a file that has the name of the new one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Existing {
    /// It stays, and writing the new file is an error.
    #[default]
    Keep,
    Replace,
}

/// A file that has its name only from [`commit`](Self::commit) on. Until then it lies beside its place under another
/// name, and it is gone when it is dropped before, so an operation that fails or is stopped leaves nothing behind and an
/// old file untouched.
#[derive(Debug)]
pub struct NewFile {
    target: PathBuf,
    /// `None` for a device or a pipe, which is written in place.
    beside: Option<PathBuf>,
    existing: Existing,
    /// `None` once the file has its name.
    writer: Option<BufWriter<File>>,
}

fn already_there() -> io::Error {
    io::Error::new(io::ErrorKind::AlreadyExists, "the file exists")
}

/// Whether the path names a pipe of Windows. The name alone tells it, because every look at such a pipe, even for its
/// metadata, connects to it and takes the place of the one who wants to write.
pub fn is_windows_pipe(path: &Path) -> bool {
    const PIPES: &str = "pipe";
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return false;
    };
    matches!(prefix.kind(), Prefix::DeviceNS(device) if device.eq_ignore_ascii_case(PIPES))
}

impl NewFile {
    pub fn create(target: impl Into<PathBuf>, existing: Existing) -> Result<Self> {
        static NUMBER: AtomicU64 = AtomicU64::new(0);
        let target = target.into();
        let write_error = |source| Error::Write {
            path: target.clone(),
            source: Arc::new(source),
        };
        // links are followed by `metadata`, a pipe or a device has nothing to replace
        if is_windows_pipe(&target) || fs::metadata(&target).is_ok_and(|known| !known.is_file() && !known.is_dir()) {
            let file = File::options().write(true).open(&target).map_err(write_error)?;
            return Ok(Self {
                target,
                beside: None,
                existing,
                writer: Some(BufWriter::with_capacity(BUFFER, file)),
            });
        }
        if existing == Existing::Keep && target.try_exists().map_err(write_error)? {
            return Err(write_error(already_there()));
        }
        let mut name = OsString::from(".");
        name.push(target.file_name().unwrap_or_default());
        name.push(format!(
            ".{}-{}.part",
            process::id(),
            NUMBER.fetch_add(1, Ordering::Relaxed)
        ));
        let beside = target.with_file_name(name);
        let file = File::options().write(true).read(true).create_new(true).open(&beside);
        let writer = Some(BufWriter::with_capacity(BUFFER, file.map_err(write_error)?));
        Ok(Self {
            target,
            beside: Some(beside),
            existing,
            writer,
        })
    }

    /// Where a file for data that does not fit into memory can lie, if this one can have others beside it.
    #[cfg(feature = "convert")]
    pub(crate) fn place_beside(&self) -> Option<PathBuf> {
        self.beside.as_ref().map(|_| self.target.clone())
    }

    /// Reads back what was written.
    #[cfg(feature = "convert")]
    pub(crate) fn read_at(&mut self, position: u64, bytes: &mut [u8]) -> io::Result<()> {
        self.seek(SeekFrom::Start(position))?;
        self.writer()?.get_mut().read_exact(bytes)
    }

    /// All that was written so far, `None` for a device or a pipe.
    #[cfg(all(feature = "transcode", feature = "mmap"))]
    pub(crate) fn read_back(&mut self) -> Result<Option<crate::MappedFile>> {
        if let Err(source) = self.writer().and_then(BufWriter::flush) {
            return Err(self.error(source));
        }
        self.beside.as_ref().map(crate::MappedFile::open).transpose()
    }

    #[cfg(all(feature = "transcode", not(feature = "mmap")))]
    pub(crate) fn read_back(&mut self) -> Result<Option<Vec<u8>>> {
        if let Err(source) = self.writer().and_then(BufWriter::flush) {
            return Err(self.error(source));
        }
        let read = self.beside.as_ref().map(fs::read).transpose();
        read.map_err(|source| Error::Read {
            path: self.target.clone(),
            source: Arc::new(source),
        })
    }

    pub fn target(&self) -> &Path {
        &self.target
    }

    /// The error of the library for a failure while writing.
    pub fn error(&self, source: io::Error) -> Error {
        Error::Write {
            path: self.target.clone(),
            source: Arc::new(source),
        }
    }

    /// Gives the file its name.
    pub fn commit(mut self) -> Result<()> {
        self.finish().map_err(|source| self.error(source))
    }

    fn finish(&mut self) -> io::Result<()> {
        self.writer()?.flush()?;
        let Some(beside) = self.beside.clone() else {
            return Ok(());
        };
        if self.existing == Existing::Keep && self.target.try_exists()? {
            return Err(already_there());
        }
        fs::rename(&beside, &self.target)?;
        self.writer = None;
        Ok(())
    }

    fn writer(&mut self) -> io::Result<&mut BufWriter<File>> {
        self.writer.as_mut().ok_or_else(|| io::ErrorKind::NotFound.into())
    }
}

impl Drop for NewFile {
    fn drop(&mut self) {
        if let Some(writer) = self.writer.take() {
            // closed first and without writing the rest, as some systems do not remove open files
            drop(writer.into_parts());
            if let Some(beside) = &self.beside {
                let _is_only_left_over = fs::remove_file(beside);
            }
        }
    }
}

impl Write for NewFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.writer()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer()?.flush()
    }
}

impl Seek for NewFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.writer()?.seek(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn pipes_are_told_from_files() {
        for pipe in [r"\\.\pipe\video", r"\\.\PIPE\video", "//./pipe/video"] {
            assert!(is_windows_pipe(Path::new(pipe)), "{pipe}");
        }
        for file in [
            r"\\.\C:\video.mp4",
            r"C:\pipe\video.mp4",
            r"\\server\pipe\video",
            "pipe",
        ] {
            assert!(!is_windows_pipe(Path::new(file)), "{file}");
        }
    }

    #[test]
    fn only_a_complete_file_has_its_name() {
        let folder = std::env::temp_dir().join(format!("vidia-new-file-{}", process::id()));
        fs::create_dir_all(&folder).unwrap();
        let target = folder.join("new.bin");
        let count = || fs::read_dir(&folder).unwrap().count();
        let mut file = NewFile::create(&target, Existing::Keep).unwrap();
        file.write_all(b"abc").unwrap();
        assert!(!target.exists());
        drop(file);
        assert_eq!(count(), 0);

        let mut file = NewFile::create(&target, Existing::Keep).unwrap();
        file.write_all(b"abc").unwrap();
        file.seek(SeekFrom::Start(1)).unwrap();
        file.write_all(b"x").unwrap();
        let late = NewFile::create(&target, Existing::Keep).unwrap();
        file.commit().unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"axc");
        late.commit().unwrap_err();
        NewFile::create(&target, Existing::Keep).unwrap_err();
        NewFile::create(&target, Existing::Replace).unwrap().commit().unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"");
        assert_eq!(count(), 1);
        fs::remove_dir_all(&folder).unwrap();
    }
}
