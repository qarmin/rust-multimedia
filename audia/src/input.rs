use alloc::{boxed::Box, format, sync::Arc, vec::Vec};
use core::{
    fmt,
    ops::Range,
    sync::atomic::{AtomicBool, Ordering},
};
#[cfg(all(feature = "std", any(feature = "avi", feature = "flv", feature = "mpegts")))]
use std::sync::{Mutex, PoisonError};

#[cfg(feature = "mpegts")]
use crate::control::LongList;
use crate::{
    control::{Cancel, Control, PIECE_BYTES},
    error::{Error, ErrorKind, Result},
    source::Source,
};

/// Bytes that are compared with zero at once.
const ZEROS_CHUNK: u64 = 1 << 16;

/// Longest sound whose frames are all counted when an estimate would do.
const MAX_COUNTED_BYTES: u64 = 1 << 24;

/// What a container around a stream tells about the time of the first frame that begins at a place or behind it.
#[cfg(feature = "mpegts")]
#[derive(Debug, Clone, Copy)]
pub(crate) struct ToldTime {
    pub(crate) place: u64,
    /// In units of 1/90 000 s, with 33 bits.
    pub(crate) time: u64,
    /// The container misses something between this one and the one before.
    pub(crate) is_behind_loss: bool,
    /// For containers that count bytes, whose time is that of the place itself. 0 for all others.
    pub(crate) bytes_per_second: u32,
}

#[cfg(feature = "mpegts")]
impl ToldTime {
    pub(crate) const TIME_RATE: u64 = 90_000;

    /// For the first frame, when that is known to begin at `offset`.
    pub(crate) fn for_frame(self, offset: u64) -> Self {
        let bytes = offset.saturating_sub(self.place).saturating_mul(Self::TIME_RATE);
        Self {
            time: self.time + bytes.checked_div(self.bytes_per_second.into()).unwrap_or(0),
            ..self
        }
    }
}

/// A source together with the control of the operation, as every demuxer holds it.
pub(crate) struct Input<'a> {
    source: Box<dyn Source + 'a>,
    size: u64,
    control: Control,
    /// A part of the source that is longer than what is read at once.
    long: Vec<u8>,
    long_start: u64,
    /// There for somebody who only asks for the length, set when it is an estimate.
    is_estimated: Option<Arc<AtomicBool>>,
    /// Bytes that the container around this stream announces and does not have.
    #[cfg(feature = "repair")]
    pub(crate) missing_bytes: u64,
    /// Recording or splitting may have stopped inside of a frame, which is no damage.
    pub(crate) ends_anywhere: bool,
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
            is_estimated: None,
            #[cfg(feature = "repair")]
            missing_bytes: 0,
            ends_anywhere: false,
            #[cfg(feature = "mpegts")]
            told_times: Arc::default(),
        }
    }

    /// Allows the length of a long file to be estimated, which leaves its tracks good for nothing but their description. The flag tells whether that was done.
    #[cfg(feature = "tags")]
    pub(crate) fn with_estimate(mut self, is_estimated: Arc<AtomicBool>) -> Self {
        self.is_estimated = Some(is_estimated);
        self
    }

    /// Whether somebody only asks for the length and the bit rate, so that what the header tells is enough.
    #[cfg(feature = "wavpack")]
    pub(crate) fn is_only_described(&self) -> bool {
        self.is_estimated.is_some()
    }

    /// Whether the length of sound of so many bytes may be estimated. Whoever does so calls [`Self::note_estimate`].
    pub(crate) fn may_estimate(&self, bytes: u64) -> bool {
        self.is_estimated.is_some() && bytes > MAX_COUNTED_BYTES
    }

    pub(crate) fn note_estimate(&self) {
        if let Some(flag) = &self.is_estimated {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// The same source for somebody who needs an input of his own for a while.
    pub(crate) fn lend(&mut self) -> Input<'_> {
        Input::new(Box::new(&mut *self.source), self.control.clone())
    }

    /// Two inputs that read the same source in turns.
    #[cfg(all(feature = "repair", any(feature = "avi", feature = "mpegts")))]
    pub(crate) fn share(self) -> [Self; 2] {
        let source = Arc::new(Mutex::new(self.source));
        [Arc::clone(&source), source].map(|source| Shared::input(source, self.size, &self.control))
    }

    /// One input and so many others that read the same source in turns.
    #[cfg(all(feature = "std", any(feature = "avi", feature = "flv", feature = "mpegts")))]
    pub(crate) fn share_among(self, others: usize) -> (Self, Vec<Self>) {
        let source = Arc::new(Mutex::new(self.source));
        let input = || Shared::input(Arc::clone(&source), self.size, &self.control);
        (input(), (0..others).map(|_| input()).collect())
    }

    /// `u64::MAX` while the end of a stream is not known.
    pub(crate) const fn size(&self) -> u64 {
        self.size
    }

    /// Whether the source is a stream whose end was not reached yet.
    pub(crate) const fn is_endless(&self) -> bool {
        self.size == u64::MAX
    }

    /// Notes the end of a stream when it lies inside of a part.
    fn learn_size(&mut self, offset: u64, len: usize) -> Result<()> {
        let cancel = &self.control.cancel;
        let read = self.source.read_at(offset, len);
        let read = read.map_err(|error| stopped(cancel, error))?.len();
        if read < len {
            self.size = match self.source.size() {
                u64::MAX => offset.saturating_add(read as u64),
                size => size,
            };
        }
        Ok(())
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
            if self.is_endless() {
                self.learn_size(offset, len)?;
            }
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
            if self.is_endless() && self.long.len() < len {
                self.learn_size(offset + self.long.len() as u64, 1)?;
            }
            0..self.long.len()
        };
        Ok(self.long.get(place).unwrap_or_default())
    }

    /// Whether a part of the source holds zeros only.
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
    #[cfg(any(
        feature = "tags",
        all(
            feature = "repair",
            any(
                feature = "ape",
                feature = "mp4",
                feature = "musepack",
                feature = "tta",
                feature = "wav"
            )
        )
    ))]
    pub(crate) fn take(&mut self, offset: u64, len: usize, what: &'static str) -> Result<Vec<u8>> {
        let bytes = self.exactly(offset, len, what)?;
        if len <= PIECE_BYTES {
            return Ok(bytes.to_vec());
        }
        if self.long_start == offset && self.long.len() == len {
            return Ok(core::mem::take(&mut self.long));
        }
        let cancel = self.control.cancel.clone();
        cancel.copy_of(self.exactly(offset, len, what)?)
    }
}

/// A source that has several readers.
#[cfg(all(feature = "std", any(feature = "avi", feature = "flv", feature = "mpegts")))]
struct Shared<'a> {
    source: Arc<Mutex<Box<dyn Source + 'a>>>,
    size: u64,
    buffer: Vec<u8>,
}

#[cfg(all(feature = "std", any(feature = "avi", feature = "flv", feature = "mpegts")))]
impl<'a> Shared<'a> {
    fn input(source: Arc<Mutex<Box<dyn Source + 'a>>>, size: u64, control: &Control) -> Input<'a> {
        let shared = Self {
            source,
            size,
            buffer: Vec::new(),
        };
        Input::new(Box::new(shared), control.clone())
    }
}

#[cfg(all(feature = "std", any(feature = "avi", feature = "flv", feature = "mpegts")))]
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
    let message = format!("no memory for {len} bytes");
    #[cfg(feature = "std")]
    return Error::io(message, std::io::ErrorKind::OutOfMemory.into());
    #[cfg(not(feature = "std"))]
    Error::new(ErrorKind::Io, message)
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
