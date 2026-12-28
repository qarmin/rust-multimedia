use std::{
    io::{self, Seek, SeekFrom, Write},
    ops::Range,
};

use crate::{
    control::{Cancel, PIECE_BYTES},
    error::{Error, Result},
    input::Input,
};

const COPY_BYTES: u64 = 1 << 16;

pub(crate) trait WriteSeek: Write + Seek {}

impl<W: Write + Seek> WriteSeek for W {}

/// Where a new file is written.
pub(crate) struct Output<'w> {
    out: &'w mut dyn WriteSeek,
    cancel: Cancel,
}

impl<'w> Output<'w> {
    pub(crate) fn new(out: &'w mut dyn WriteSeek, cancel: Cancel) -> Self {
        Self { out, cancel }
    }

    /// For somebody who writes a part of the file.
    #[cfg(any(all(feature = "repair", feature = "wav"), all(feature = "cut", feature = "ogg")))]
    pub(crate) fn lend(&mut self) -> Output<'_> {
        Output {
            out: &mut *self.out,
            cancel: self.cancel.clone(),
        }
    }

    pub(crate) fn position(&mut self) -> Result<u64> {
        self.out.stream_position().map_err(|error| self.failed(error))
    }

    pub(crate) fn write(&mut self, data: &[u8]) -> Result<()> {
        for piece in data.chunks(PIECE_BYTES) {
            self.cancel.check()?;
            let written = self.out.write_all(piece);
            written.map_err(|error| self.failed(error))?;
        }
        Ok(())
    }

    /// Appends a part of a source.
    pub(crate) fn copy(&mut self, from: &mut Input<'_>, range: Range<u64>) -> Result<()> {
        let mut offset = range.start;
        while offset < range.end {
            let len = (range.end - offset).min(COPY_BYTES);
            self.write(from.exactly(offset, len as usize, "a part that is to be copied")?)?;
            offset += len;
            from.control().report(offset, from.size());
        }
        Ok(())
    }

    #[cfg(feature = "tags")]
    pub(crate) fn go_to(&mut self, offset: u64) -> Result<()> {
        self.out
            .seek(SeekFrom::Start(offset))
            .map(drop)
            .map_err(|error| self.failed(error))
    }

    /// Replaces bytes that are already written and goes back to the end.
    pub(crate) fn overwrite(&mut self, offset: u64, data: &[u8]) -> Result<()> {
        self.out
            .seek(SeekFrom::Start(offset))
            .map_err(|error| self.failed(error))?;
        self.write(data)?;
        self.out
            .seek(SeekFrom::End(0))
            .map(drop)
            .map_err(|error| self.failed(error))
    }

    pub(crate) fn flush(&mut self) -> Result<()> {
        self.out.flush().map_err(|error| self.failed(error))
    }

    /// A file that is written by [`crate::slow_file::SlowFile`] fails as well when it is stopped.
    fn failed(&self, source: io::Error) -> Error {
        if self.cancel.is_cancelled() {
            return Error::cancelled();
        }
        // A writer inside of this crate has a reason of its own.
        match source.downcast::<Error>() {
            Ok(error) => error,
            Err(source) => Error::io("cannot write the new file", source),
        }
    }
}
