use alloc::{borrow::Cow, boxed::Box, format};
use core::{fmt, time::Duration};
#[cfg(feature = "std")]
use std::{io, path::Path, sync::Arc};

pub type Result<T, E = Error> = core::result::Result<T, E>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum ErrorKind {
    /// Reading or writing failed; says nothing about the content.
    Io,
    /// No known format was recognized.
    UnknownFormat,
    /// The data breaks the rules of its format.
    Damaged,
    /// The data ends before it should.
    Truncated,
    /// The data may be fine, but this build or this library cannot process it. Never a verdict about the file.
    Unsupported,
    /// Processing would go beyond [`crate::Limits`].
    LimitExceeded,
    /// The caller asked for something that does not exist, such as a missing track.
    InvalidRequest,
    Cancelled,
}

/// What went wrong and, where known, at which byte of the source and at which time of the sound.
#[expect(
    clippy::error_impl_error,
    reason = "the one error type of the library, used as audia::Error"
)]
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(
    feature = "serde",
    serde(from = "crate::stored::StoredError", into = "crate::stored::StoredError")
)]
pub struct Error(Box<Details>);

#[derive(Debug, Clone)]
struct Details {
    kind: ErrorKind,
    message: Cow<'static, str>,
    offset: Option<u64>,
    time: Option<Duration>,
    #[cfg(feature = "std")]
    source: Option<Arc<io::Error>>,
}

impl Error {
    pub fn new(kind: ErrorKind, message: impl Into<Cow<'static, str>>) -> Self {
        Self(Box::new(Details {
            kind,
            message: message.into(),
            offset: None,
            time: None,
            #[cfg(feature = "std")]
            source: None,
        }))
    }

    pub fn damaged(message: impl Into<Cow<'static, str>>, offset: u64) -> Self {
        Self::new(ErrorKind::Damaged, message).at_offset(offset)
    }

    pub fn truncated(message: impl Into<Cow<'static, str>>, offset: u64) -> Self {
        Self::new(ErrorKind::Truncated, message).at_offset(offset)
    }

    pub fn unsupported(message: impl Into<Cow<'static, str>>) -> Self {
        Self::new(ErrorKind::Unsupported, message)
    }

    pub fn limit(what: &str, limit: impl fmt::Display) -> Self {
        Self::new(ErrorKind::LimitExceeded, format!("{what} exceeds the limit of {limit}"))
    }

    #[cfg(feature = "std")]
    pub fn io(message: impl Into<Cow<'static, str>>, source: io::Error) -> Self {
        let mut error = Self::new(ErrorKind::Io, message);
        error.0.source = Some(Arc::new(source));
        error
    }

    #[cfg(feature = "std")]
    pub(crate) fn reading(path: &Path, source: io::Error) -> Self {
        Self::io(format!("cannot read {path:?}"), source)
    }

    pub(crate) fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, "cancelled")
    }

    #[must_use]
    pub fn at_offset(mut self, offset: u64) -> Self {
        self.0.offset = Some(offset);
        self
    }

    #[must_use]
    pub fn at_time(mut self, time: Duration) -> Self {
        self.0.time = Some(time);
        self
    }

    /// Adds a time when the error has none.
    #[must_use]
    pub(crate) fn or_at_time(mut self, time: Option<Duration>) -> Self {
        self.0.time = self.0.time.or(time);
        self
    }

    pub fn kind(&self) -> ErrorKind {
        self.0.kind
    }

    /// The bare description, without the place that `Display` adds.
    pub fn message(&self) -> &str {
        &self.0.message
    }

    /// Byte of the source.
    pub fn offset(&self) -> Option<u64> {
        self.0.offset
    }

    /// Time from the start of the sound.
    pub fn time(&self) -> Option<Duration> {
        self.0.time
    }

    /// Whether the error says that the content is wrong, as opposed to not being understood or not being readable.
    pub fn is_damage(&self) -> bool {
        matches!(self.kind(), ErrorKind::Damaged | ErrorKind::Truncated)
    }
}

pub(crate) fn write_place(f: &mut fmt::Formatter<'_>, offset: Option<u64>, time: Option<Duration>) -> fmt::Result {
    if let Some(offset) = offset {
        write!(f, " at byte {offset}")?;
    }
    if let Some(time) = time {
        write!(f, " ({:.3} s)", time.as_secs_f64())?;
    }
    Ok(())
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.kind() == ErrorKind::Unsupported {
            f.write_str("unsupported: ")?;
        }
        f.write_str(self.message())?;
        write_place(f, self.offset(), self.time())
    }
}

impl core::error::Error for Error {
    #[cfg(feature = "std")]
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        self.0.source.as_deref().map(|source| source as _)
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    #[test]
    fn shows_the_place() {
        let error = Error::damaged("wrong checksum of a frame", 1234).at_time(Duration::from_millis(1500));
        assert_eq!(error.to_string(), "wrong checksum of a frame at byte 1234 (1.500 s)");
        assert!(error.is_damage());
        assert!(!Error::unsupported("codec dts").is_damage());
    }
}
