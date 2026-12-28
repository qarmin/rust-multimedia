use std::{
    fmt,
    io::{ErrorKind, Read},
};

use super::{Source, slice_at};
use crate::{
    control::{Cancel, PIECE_BYTES},
    error::{Error, Result},
};

/// Longer than the largest covers in front of the sound, which are looked at twice.
const HISTORY_BYTES: usize = 1 << 23;

/// Anything that can only be read forward: standard input, a pipe, the answer of a web server.
///
/// It is made for [`crate::AudioReader`], [`crate::decode`] and the packets of [`crate::containers::open`], with the formats for which [`crate::containers::ContainerFormat::reads_forward`] is true; the others need the end of the file first and are refused as unsupported. The length of the sound is only known when a header tells it.
///
/// What was read stays in memory for a while, so that a seek can go back a little. Going back further is an error of the kind [`crate::ErrorKind::Unsupported`], never damage, and a seek forward reads everything up to there. Everything else, such as checks, tags and repairs, reads files several times: read the whole stream into a `Vec<u8>` for them, which is a source too.
///
/// A read that waits for the other side only notices [`Cancel`] when it returns; give the reader a time limit of its own when that can take long.
pub struct StreamSource<R> {
    inner: R,
    buffer: Vec<u8>,
    /// Place of `buffer` in the stream.
    start: u64,
    /// Bytes that stay in front of the last read.
    history: usize,
    has_ended: bool,
    cancel: Cancel,
}

impl<R> fmt::Debug for StreamSource<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamSource")
            .field("start", &self.start)
            .field("buffered", &self.buffer.len())
            .field("has_ended", &self.has_ended)
            .finish_non_exhaustive()
    }
}

impl<R: Read> StreamSource<R> {
    /// Keeps the last 8 MiB, and for a moment twice as much.
    pub fn new(inner: R) -> Self {
        Self::with_history(inner, HISTORY_BYTES)
    }

    /// Keeps at least so many bytes in front of the last read. With less than 1 MiB files with large pictures or damage may not be readable.
    pub fn with_history(inner: R, bytes: usize) -> Self {
        Self {
            inner,
            buffer: Vec::new(),
            start: 0,
            history: bytes,
            has_ended: false,
            cancel: Cancel::default(),
        }
    }

    const fn end(&self) -> u64 {
        self.start + self.buffer.len() as u64
    }

    /// Reads up to `end` for somebody who wants what comes from `offset` on.
    fn load(&mut self, offset: u64, end: u64) -> Result<()> {
        while !self.has_ended && self.end() < end {
            self.cancel.check()?;
            self.forget_before(offset);
            let place = self.end();
            let wanted = (end - place).min(PIECE_BYTES as u64) as usize;
            let old_len = self.buffer.len();
            self.buffer.resize(old_len + wanted, 0);
            let read = self.inner.read(self.buffer.get_mut(old_len..).unwrap_or_default());
            let len = read.as_ref().map_or(0, |&read| read.min(wanted));
            self.buffer.truncate(old_len + len);
            match read {
                Ok(0) => self.has_ended = true,
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(Error::io("cannot read the stream", error).at_offset(place)),
            }
        }
        Ok(())
    }

    /// Drops what nobody needs, but only when it is much, because the rest has to be moved.
    fn forget_before(&mut self, offset: u64) {
        let unneeded = offset.min(self.end()).saturating_sub(self.start) as usize;
        let unneeded = unneeded.saturating_sub(self.history);
        if unneeded >= self.history.max(PIECE_BYTES) {
            self.buffer.drain(..unneeded);
            self.start += unneeded as u64;
        }
    }
}

impl<R: Read + Send> Source for StreamSource<R> {
    /// `u64::MAX` until the end was reached.
    fn size(&self) -> u64 {
        if self.has_ended { self.end() } else { u64::MAX }
    }

    fn read_at(&mut self, offset: u64, len: usize) -> Result<&[u8]> {
        self.load(offset, offset.saturating_add(len as u64))?;
        let Some(place) = offset.checked_sub(self.start) else {
            let message = "going back in a stream that can only be read forward";
            return Err(Error::unsupported(message).at_offset(offset));
        };
        Ok(slice_at(&self.buffer, place, len))
    }

    fn set_cancel(&mut self, cancel: &Cancel) {
        self.cancel = cancel.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands out a few bytes at once, as a network does.
    struct Drops(Vec<u8>, usize);

    impl Read for Drops {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            let rest = &self.0[self.1.min(self.0.len())..];
            let len = rest.len().min(out.len()).min(1000);
            out[..len].copy_from_slice(&rest[..len]);
            self.1 += len;
            Ok(len)
        }
    }

    #[test]
    fn reads_forward_and_a_little_back() {
        let data: Vec<u8> = (0..3_000_000_u32).map(|value| (value % 251) as u8).collect();
        let mut source = StreamSource::with_history(Drops(data.clone(), 0), 1000);
        assert_eq!(source.size(), u64::MAX);
        assert_eq!(source.read_at(0, 10).unwrap(), &data[..10]);
        assert_eq!(source.read_at(5000, 3000).unwrap(), &data[5000..8000]);
        assert_eq!(source.read_at(4000, 100).unwrap(), &data[4000..4100]);
        assert_eq!(source.read_at(2_000_000, 100).unwrap(), &data[2_000_000..2_000_100]);
        assert_eq!(source.read_at(1_999_500, 100).unwrap(), &data[1_999_500..1_999_600]);
        assert!(source.buffer.len() < 2 * PIECE_BYTES);
        let error = source.read_at(0, 10).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Unsupported);
        assert_eq!(source.read_at(2_999_990, 100).unwrap(), &data[2_999_990..]);
        assert_eq!(source.size(), 3_000_000);
        assert!(source.read_at(5_000_000, 1).unwrap().is_empty());
    }

    #[test]
    fn a_stop_ends_reading() {
        let mut source = StreamSource::new(std::io::repeat(0));
        let cancel = Cancel::default();
        source.set_cancel(&cancel);
        assert_eq!(source.read_at(1 << 20, 4).unwrap(), &[0; 4]);
        cancel.cancel();
        let error = source.read_at(1 << 21, 4).unwrap_err();
        assert_eq!(error.kind(), crate::ErrorKind::Cancelled);
    }
}
