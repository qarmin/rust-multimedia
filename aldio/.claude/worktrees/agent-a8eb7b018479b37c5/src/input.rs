#[cfg(feature = "mpegts")]
use std::sync::Arc;
#[cfg(all(feature = "repair", feature = "mpegts"))]
use std::sync::{Mutex, PoisonError};
use std::{fmt, ops::Range};

#[cfg(feature = "mpegts")]
use crate::control::LongList;
use crate::{
    control::{Cancel, Control, PIECE_BYTES},
    error::{Error, ErrorKind, Result},
    source::Source,
};

/// Bytes that are compared with zero at once.
const ZEROS_CHUNK: u64 = 1 << 16;

/// What a container around a stream tells about the time of the first frame that begins at a place or behind it.
#[cfg(feature = "mpegts")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct ToldTime {
    pub(crate) place: u64,
    /// In units of 1/90 000 s, with 33 bits.
    pub(crate) time: u64,
    /// The container misses something between this one and the one before.
    pub(crate) is_behind_loss: bool,
}

/// A source together with the control of the operation, as every demuxer holds it.
pub(crate) struct Input<'a> {
    source: Box<dyn Source + 'a>,
    size: u64,
    control: Control,
    /// A part of the source that is longer than what is read at once.
    long: Vec<u8>,
    long_start: u64,
    /// In the order of their places.
    #[cfg(feature = "mpegts")]
    pub(crate) told_times: Arc<LongList<ToldTime>>,
}

impl fmt::Debug for Input<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Input")
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl<'a> Input<'a> {
    /// For writers that copy nothing from an old file.
    #[cfg(all(feature = "cut", feature = "matroska"))]
    pub(crate) fn empty() -> Self {
        Self::new(Box::new(&[][..]), Control::default())
    }

    pub(crate) fn new(mut source: Box<dyn Source + 'a>, control: Control) -> Self {
        source.set_cancel(&control.cancel);
        let size = source.size();
        Self {
            source,
            size,
            control,
            long: Vec::new(),
            long_start: 0,
            #[cfg(feature = "mpegts")]
            told_times: Arc::default(),
        }
    }

    /// The same source for somebody who needs an input of his own for a while.
    #[cfg(feature = "repair")]
    pub(crate) fn lend(&mut self) -> Input<'_> {
        Input::new(Box::new(&mut *self.source), self.control.clone())
    }

    /// Two inputs that read the same source in turns.
    #[cfg(all(feature = "repair", feature = "mpegts"))]
    pub(crate) fn share(self) -> [Self; 2] {
        let source = Arc::new(Mutex::new(self.source));
        [Arc::clone(&source), source].map(|source| {
            let shared = Shared {
                source,
                size: self.size,
                buffer: Vec::new(),
            };
            Self::new(Box::new(shared), self.control.clone())
        })
    }

    pub(crate) const fn size(&self) -> u64 {
        self.size
    }

    pub(crate) const fn control(&self) -> &Control {
        &self.control
    }

    /// Goes on with another way to report the progress.
    #[cfg(any(feature = "repair", feature = "tags"))]
    pub(crate) fn set_control(&mut self, control: Control) {
        self.control = control;
    }

    /// At most `len` bytes, fewer only at the end of the source.
    pub(crate) fn up_to(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        self.control.cancel.check()?;
        if len <= PIECE_BYTES {
            let cancel = &self.control.cancel;
            return self.source.read_at(offset, len).map_err(|error| stopped(cancel, error));
        }
        self.read_long(offset, len)
    }

    /// Reads in pieces, so that no read keeps the operation from being stopped.
    fn read_long(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let len = usize::try_from(self.size.saturating_sub(offset)).map_or(len, |left| len.min(left));
        let is_there = offset.checked_sub(self.long_start).and_then(|start| {
            let start = usize::try_from(start).ok()?;
            let end = start.checked_add(len)?;
            (end <= self.long.len()).then_some(start..end)
        });
        let place = if let Some(place) = is_there {
            place
        } else {
            self.long.clear();
            self.long_start = offset;
            if self.size < u64::MAX {
                // The source can fill all of it, and growing would copy it again and again.
                self.long.try_reserve_exact(len).map_err(|_| too_long(len))?;
            }
            while self.long.len() < len {
                self.control.cancel.check()?;
                let wanted = (len - self.long.len()).min(PIECE_BYTES);
                let cancel = &self.control.cancel;
                let piece = self.source.read_at(offset + self.long.len() as u64, wanted);
                let piece = piece.map_err(|error| stopped(cancel, error))?;
                let read = piece.len();
                self.long.try_reserve(read).map_err(|_| too_long(len))?;
                self.long.extend_from_slice(piece);
                if read < wanted {
                    break;
                }
            }
            0..self.long.len()
        };
        Ok(self.long.get(place).unwrap_or_default())
    }

    /// Whether a part of the source holds zeros only.
    #[cfg(any(
        feature = "aac",
        feature = "ac3",
        feature = "flac",
        feature = "mp3",
        feature = "ogg",
        feature = "sbc"
    ))]
    pub(crate) fn is_zeros(&mut self, mut part: Range<u64>) -> Result<bool> {
        while !part.is_empty() {
            let len = (part.end - part.start).min(ZEROS_CHUNK) as usize;
            if self
                .exactly(part.start, len, "the sound")?
                .iter()
                .any(|&byte| byte != 0)
            {
                return Ok(false);
            }
            part.start += len as u64;
        }
        Ok(true)
    }

    /// Exactly `len` bytes; `what` names them when the source ends before.
    pub(crate) fn exactly(&mut self, offset: u64, len: usize, what: &'static str) -> Result<&[u8]> {
        let bytes = self.up_to(offset, len)?;
        if bytes.len() < len {
            let end = offset.saturating_add(bytes.len() as u64);
            return Err(Error::truncated(format!("the file ends inside {what}"), end));
        }
        Ok(bytes)
    }

    /// Like [`Self::exactly`] for somebody who keeps the bytes.
    #[cfg(any(feature = "tags", all(feature = "repair", feature = "ape")))]
    pub(crate) fn take(&mut self, offset: u64, len: usize, what: &'static str) -> Result<Vec<u8>> {
        let bytes = self.exactly(offset, len, what)?;
        if len <= PIECE_BYTES {
            return Ok(bytes.to_vec());
        }
        if self.long_start == offset && self.long.len() == len {
            return Ok(std::mem::take(&mut self.long));
        }
        let cancel = self.control.cancel.clone();
        cancel.copy_of(self.exactly(offset, len, what)?)
    }
}

/// A source that has several readers.
#[cfg(all(feature = "repair", feature = "mpegts"))]
struct Shared<'a> {
    source: Arc<Mutex<Box<dyn Source + 'a>>>,
    size: u64,
    buffer: Vec<u8>,
}

#[cfg(all(feature = "repair", feature = "mpegts"))]
impl Source for Shared<'_> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        let mut source = self.source.lock().unwrap_or_else(PoisonError::into_inner);
        self.buffer.clear();
        self.buffer.extend_from_slice(source.read_at(offset, len)?);
        Ok(&self.buffer)
    }

    fn set_cancel(&mut self, cancel: &Cancel) {
        let mut source = self.source.lock().unwrap_or_else(PoisonError::into_inner);
        source.set_cancel(cancel);
    }
}

/// A new file that is read again gives up like a broken one when the operation is stopped while the disk is busy.
fn stopped(cancel: &Cancel, error: Error) -> Error {
    if error.kind() == ErrorKind::Io && cancel.is_cancelled() {
        Error::cancelled()
    } else {
        error
    }
}

fn too_long(len: usize) -> Error {
    Error::io(
        format!("no memory for {len} bytes"),
        std::io::ErrorKind::OutOfMemory.into(),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    use super::*;

    #[test]
    fn a_read_that_fails_because_of_a_stop_is_no_error_of_the_disk() {
        struct Stopped(Arc<AtomicBool>);

        impl Source for Stopped {
            fn size(&self) -> u64 {
                1 << 20
            }

            fn read_at(&mut self, _offset: u64, _len: usize) -> Result<&[u8]> {
                self.0.store(true, Ordering::Relaxed);
                Err(Error::io("cannot read", std::io::Error::other("given up")))
            }
        }

        for len in [1, 1 << 19] {
            let flag = Arc::new(AtomicBool::new(false));
            let asked = Arc::clone(&flag);
            let control = Control {
                cancel: Cancel::from_fn(move || asked.load(Ordering::Relaxed)),
                ..Control::default()
            };
            let mut input = Input::new(Box::new(Stopped(flag)), control);
            assert_eq!(input.up_to(0, len).unwrap_err().kind(), ErrorKind::Cancelled);
        }
    }
}
