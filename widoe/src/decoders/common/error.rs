use std::{io, path::PathBuf, sync::Arc};

use crate::decoders::common::media::VideoCodec;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[expect(
    clippy::error_impl_error,
    reason = "the one error type of the library, used as crate::Error"
)]
#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("cannot read {path:?}")]
    Read {
        path: PathBuf,
        #[source]
        source: Arc<io::Error>,
    },
    #[error("cannot write {path:?}")]
    Write {
        path: PathBuf,
        #[source]
        source: Arc<io::Error>,
    },
    #[error("the file format was not recognized")]
    UnknownFormat,
    #[error("malformed {what} at byte {offset}")]
    Malformed { what: &'static str, offset: u64 },
    #[error("data ends inside {what} at byte {offset}")]
    Truncated { what: &'static str, offset: u64 },
    /// The data may be fine, but this build or this library cannot process it. Never a verdict about the file.
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("{what} exceeds the limit of {limit}")]
    LimitExceeded { what: &'static str, limit: u64 },
    /// A decoder panicked. A bug of the library, not a verdict about the file.
    #[error("internal failure of the {codec} decoder at byte {offset}")]
    Internal { codec: VideoCodec, offset: u64 },
    /// A new file was read back and does not have in it what was written. It was not kept.
    #[error("the new file is wrong: {0}")]
    WrongResult(String),
    /// The sound and all else that is copied need nearly as many bytes as the new file may have, or more.
    #[error("a file of {wanted} bytes has no room for its video, all else in it takes {needed}")]
    TargetTooSmall { wanted: u64, needed: u64 },
    #[error("cancelled")]
    Cancelled,
}

impl From<imagia::Error> for Error {
    fn from(error: imagia::Error) -> Self {
        Self::Unsupported(format!("picture: {error}"))
    }
}
